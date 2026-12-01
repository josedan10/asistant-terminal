import { useEffect, useState } from "react";
import { ApprovalsPanel } from "./ApprovalsPanel.tsx";
import type { Fetcher } from "./approvals.ts";
import { Board } from "./Board.tsx";
import { type BoardStore, BoardStore as Store, useBoard, watchBoard } from "./board.ts";
import type { Controls } from "./controls.ts";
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
}) {
  const [store] = useState(() => new Store());
  const [selected, setSelected] = useState<string | null>(null);
  const [launching, setLaunching] = useState(false);
  const [prefs, setPrefs] = useState<Prefs>(() => loadPrefs());
  useNotifications(store, prefs, notifier);
  const first = useBoard(store, (s) => {
    for (const c of s.cards.values()) if (!c.parentId && !ended(c.state)) return c.id;
    return null;
  });
  useEffect(() => {
    if (autoOpen && first) setSelected((cur) => cur ?? first);
  }, [autoOpen, first]);
  useEffect(() => {
    void start(store);
    return () => store.dispose();
  }, [store, start]);
  return (
    <main className="flex h-screen flex-col bg-neutral-950 text-neutral-100">
      <header className="flex items-baseline justify-between px-6 pt-5 pb-3">
        <h1 className="text-2xl font-semibold tracking-tight">Rook Mission Control</h1>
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
