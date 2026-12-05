import { useCallback, useEffect, useState } from "react";
import { AccountPanel } from "./AccountPanel.tsx";
import type { AccountApi, AccountConfig } from "./account.ts";
import { useNow } from "./clock.ts";
import { duration } from "./format.ts";
import {
  type AuditEntry,
  KIND_LABEL,
  type Project,
  type SyncApi,
  type SyncStatus,
  tauriSync,
} from "./sync.ts";

const STATE_TEXT: Record<SyncStatus["state"], string> = {
  off: "Off",
  connecting: "Connecting…",
  online: "Online",
  offline: "Offline, retrying",
};

function Ago({ at }: { at: number }) {
  const age = useNow() - at;
  return <>{age < 60_000 ? "just now" : `${duration(age)} ago`}</>;
}

/** Remote access: turn syncing to the relay on or off, and see what remote commands did. */
export function SyncSettings({
  api = tauriSync,
  account,
  accountConfig = null,
}: {
  api?: SyncApi;
  /** Sign-in and computers. Left out, the menu has no account section. */
  account?: AccountApi;
  accountConfig?: AccountConfig | null;
}) {
  const [open, setOpen] = useState(false);
  const [status, setStatus] = useState<SyncStatus | null>(null);
  const [entries, setEntries] = useState<AuditEntry[]>([]);
  const [more, setMore] = useState<number | undefined>();
  const [error, setError] = useState<string | null>(null);
  const [relay, setRelay] = useState("");
  const [token, setToken] = useState("");
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [projects, setProjects] = useState<Project[]>([]);
  const [pName, setPName] = useState("");
  const [pPath, setPPath] = useState("");

  const load = useCallback(async () => {
    try {
      setStatus(await api.status());
      const page = await api.audit();
      setEntries(page.entries);
      setMore(page.nextBefore);
      setProjects((await api.projects()).projects);
    } catch (e) {
      setError(String(e));
    }
  }, [api]);

  // Nothing is asked of the daemon until the panel is opened; then it stays current.
  useEffect(() => {
    if (!open) return;
    void load();
    const t = setInterval(() => void load(), 5_000);
    return () => clearInterval(t);
  }, [open, load]);

  const run = async (action: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await action();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
    await load();
  };

  const enable = (e: React.FormEvent) => {
    e.preventDefault();
    const t = token;
    // The token leaves this component's state at once; only the daemon keeps it.
    setToken("");
    void run(() => api.enable(relay.trim(), t));
  };

  const addProject = (e: React.FormEvent) => {
    e.preventDefault();
    const name = pName.trim();
    const path = pPath.trim();
    void run(async () => {
      await api.addProject(name, path);
      setPName("");
      setPPath("");
    });
  };

  const pair = (e: React.FormEvent) => {
    e.preventDefault();
    const c = code.trim();
    // Like the token, the code leaves the page's state at once; it is single-use anyway.
    setCode("");
    void run(() => api.pair(relay.trim(), c));
  };

  const loadMore = async () => {
    if (more === undefined) return;
    try {
      const page = await api.audit(more);
      setEntries((cur) => [...cur, ...page.entries]);
      setMore(page.nextBefore);
    } catch (e) {
      setError(String(e));
    }
  };

  return (
    <details className="relative text-sm" onToggle={(e) => setOpen(e.currentTarget.open)}>
      <summary className="cursor-pointer rounded px-2 py-1 text-neutral-300 hover:text-white">
        Remote access
      </summary>
      <div className="absolute right-0 z-10 mt-1 flex max-h-[80vh] w-96 flex-col gap-3 overflow-auto rounded border border-neutral-700 bg-neutral-900 p-3">
        {status && (
          <p className="text-neutral-200">
            <span className="font-medium">{STATE_TEXT[status.state]}</span>
            {status.relayUrl && <span className="text-neutral-400"> · {status.relayUrl}</span>}
            {status.enabled && (
              <span className="text-neutral-500">
                {" "}
                · since <Ago at={status.since} />
              </span>
            )}
          </p>
        )}
        {status?.lastError && (
          <p className="text-xs text-amber-300">Last problem: {status.lastError}</p>
        )}
        {status?.enabled ? (
          <button
            type="button"
            disabled={busy}
            onClick={() => void run(() => api.disable())}
            className="self-start rounded border border-neutral-600 px-2 py-1 text-neutral-200 hover:bg-neutral-800 disabled:opacity-50"
          >
            Turn off
          </button>
        ) : (
          <div className="flex flex-col gap-2">
            <label className="flex flex-col gap-1 text-xs text-neutral-400">
              Relay address
              <input
                value={relay}
                onChange={(e) => setRelay(e.target.value)}
                placeholder="wss://relay.example.com"
                spellCheck={false}
                autoComplete="off"
                className="rounded border border-neutral-700 bg-neutral-950 px-2 py-1 text-sm text-neutral-100"
              />
            </label>
            <form onSubmit={pair} className="flex flex-col gap-2">
              <label className="flex flex-col gap-1 text-xs text-neutral-400">
                Pairing code
                <input
                  type="password"
                  value={code}
                  onChange={(e) => setCode(e.target.value)}
                  placeholder="rkp_…"
                  spellCheck={false}
                  autoComplete="off"
                  className="rounded border border-neutral-700 bg-neutral-950 px-2 py-1 text-sm text-neutral-100"
                />
              </label>
              <p className="text-xs text-neutral-500">
                One use, short-lived. This computer swaps it for its own key, stored only in your
                system keychain, and only ever connects out to the relay.
              </p>
              <button
                type="submit"
                disabled={busy || relay.trim() === "" || code.trim() === ""}
                className="self-start rounded bg-emerald-600 px-3 py-1 text-white hover:bg-emerald-500 disabled:opacity-50"
              >
                Pair this computer
              </button>
            </form>
            <details className="text-xs text-neutral-400">
              <summary className="cursor-pointer">Have a device token instead?</summary>
              <form onSubmit={enable} className="mt-2 flex flex-col gap-2">
                <label className="flex flex-col gap-1">
                  Device token
                  <input
                    type="password"
                    value={token}
                    onChange={(e) => setToken(e.target.value)}
                    spellCheck={false}
                    autoComplete="off"
                    className="rounded border border-neutral-700 bg-neutral-950 px-2 py-1 text-sm text-neutral-100"
                  />
                </label>
                <button
                  type="submit"
                  disabled={busy || relay.trim() === "" || token === ""}
                  className="self-start rounded border border-neutral-600 px-3 py-1 text-neutral-200 hover:bg-neutral-800 disabled:opacity-50"
                >
                  Turn on
                </button>
              </form>
            </details>
          </div>
        )}
        {error && (
          <p role="alert" className="text-xs text-red-400">
            {error}
          </p>
        )}
        {account && open && (
          <AccountPanel
            api={account}
            config={accountConfig}
            relayUrl={relay}
            onPaired={() => void load()}
          />
        )}
        <section aria-label="Shared folders">
          <h3 className="mb-1 text-xs font-medium tracking-wide text-neutral-400 uppercase">
            Shared folders
          </h3>
          <p className="mb-2 text-xs text-neutral-500">
            {projects.length === 0
              ? "No folders are listed, so every session is shared. List a folder to share only work inside the folders you list. Viewers see the name, never the path."
              : "Only work inside these folders is shared. Viewers see the name, never the path."}
          </p>
          <ul className="mb-2 flex flex-col gap-1 text-xs">
            {projects.map((p) => (
              <li key={p.id} className="flex items-baseline gap-2 text-neutral-300">
                <span className="font-medium">{p.id}</span>
                <span className="min-w-0 flex-1 truncate text-neutral-500" title={p.path}>
                  {p.path}
                </span>
                <button
                  type="button"
                  disabled={busy}
                  aria-label={`Stop sharing ${p.id}`}
                  onClick={() => void run(() => api.removeProject(p.id))}
                  className="text-neutral-400 underline hover:text-white disabled:opacity-50"
                >
                  Remove
                </button>
              </li>
            ))}
          </ul>
          <form onSubmit={addProject} className="flex flex-col gap-1">
            <input
              aria-label="Project name"
              value={pName}
              onChange={(e) => setPName(e.target.value)}
              placeholder="name, e.g. api"
              spellCheck={false}
              autoComplete="off"
              className="rounded border border-neutral-700 bg-neutral-950 px-2 py-1 text-xs text-neutral-100"
            />
            <input
              aria-label="Project folder"
              value={pPath}
              onChange={(e) => setPPath(e.target.value)}
              placeholder="/path/to/the/folder"
              spellCheck={false}
              autoComplete="off"
              className="rounded border border-neutral-700 bg-neutral-950 px-2 py-1 text-xs text-neutral-100"
            />
            <button
              type="submit"
              disabled={busy || pName.trim() === "" || pPath.trim() === ""}
              className="self-start rounded border border-neutral-600 px-2 py-1 text-xs text-neutral-200 hover:bg-neutral-800 disabled:opacity-50"
            >
              Share folder
            </button>
          </form>
        </section>
        <section aria-label="Remote commands">
          <h3 className="mb-1 text-xs font-medium tracking-wide text-neutral-400 uppercase">
            Remote commands
          </h3>
          {entries.length === 0 ? (
            <p className="text-xs text-neutral-500">Nothing has been sent from outside yet.</p>
          ) : (
            <ul className="flex flex-col gap-1 text-xs">
              {entries.map((e) => (
                <li key={e.id} className="flex flex-wrap gap-x-2 text-neutral-300">
                  <span className={e.ok ? "text-emerald-400" : "text-red-400"}>
                    {e.ok ? "done" : "refused"}
                  </span>
                  <span>{KIND_LABEL[e.kind] ?? e.kind}</span>
                  {e.target && <span className="text-neutral-500">{e.target}</span>}
                  <span className="ml-auto text-neutral-500">
                    <Ago at={e.ts} />
                  </span>
                  {e.reason && <span className="w-full text-neutral-500">{e.reason}</span>}
                </li>
              ))}
            </ul>
          )}
          {more !== undefined && (
            <button
              type="button"
              onClick={() => void loadMore()}
              className="mt-2 text-xs text-neutral-400 underline hover:text-white"
            >
              Older
            </button>
          )}
        </section>
      </div>
    </details>
  );
}
