import { useEffect, useMemo, useState } from "react";
import { ApprovalsPanel } from "./ApprovalsPanel.tsx";
import { configFromEnv, tauriAccount } from "./account.ts";
import type { Fetcher } from "./approvals.ts";
import { Board } from "./Board.tsx";
import { type BoardStore, BoardStore as Store, useBoard, watchBoard } from "./board.ts";
import { CommandBar } from "./CommandBar.tsx";
import { buildCommands } from "./commands.ts";
import { type Controls, tauriControls } from "./controls.ts";
import { ended } from "./format.ts";
import { Launcher } from "./Launcher.tsx";
import type { LauncherApi } from "./launcher.ts";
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
import { SessionDetail } from "./SessionDetail.tsx";
import { SyncSettings } from "./SyncSettings.tsx";
import type { SyncApi } from "./sync.ts";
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
}) {
  const [store] = useState(() => new Store());
  const [selected, setSelected] = useState<string | null>(null);
  const [launching, setLaunching] = useState(false);
  const [barOpen, setBarOpen] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [prefs, setPrefs] = useState<Prefs>(() => loadPrefs());
  useNotifications(store, prefs, notifier);
  const first = useBoard(store, (s) => {
    for (const c of s.cards.values()) if (!c.parentId && !ended(c.state)) return c.id;
    return null;
  });
  useEffect(() => {
    if (autoOpen && first) setSelected((cur) => cur ?? first);
  }, [autoOpen, first]);
  const cards = useBoard(store, (s) => s.cards);
  const commands = useMemo(
    () =>
      buildCommands(cards, {
        openSession: setSelected,
        stopSession: (id) => {
          setActionError(null);
          (controls ?? tauriControls).stop(id, false).catch((e) => setActionError(String(e)));
        },
        newSession: () => setLaunching(true),
        reviewApprovals: () => document.getElementById("approvals")?.focus(),
        showBoard: () => setSelected(null),
      }),
    [cards, controls],
  );
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setBarOpen((open) => !open);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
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
            onClick={() => setLaunching(true)}
            className="rounded bg-emerald-600 px-3 py-1 text-sm text-white hover:bg-emerald-500"
          >
            New session
          </button>
        </div>
      </header>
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
      <div className="flex min-h-0 flex-1 gap-6 px-6 pb-6">
        <div className="min-w-0 flex-1">
          <Board store={store} onSelect={setSelected} />
        </div>
        {selected ? (
          <aside className="flex w-[40rem] max-w-[55%] shrink-0 flex-col">
            <SessionDetail
              key={selected}
              store={store}
              id={selected}
              onClose={() => setSelected(null)}
              onOpen={setSelected}
              controls={controls}
              fetcher={timelineFetcher}
            />
          </aside>
        ) : (
          <aside className="w-72 shrink-0 overflow-auto">
            <PlansPanel fetcher={plansFetcher} />
          </aside>
        )}
      </div>
    </main>
  );
}
