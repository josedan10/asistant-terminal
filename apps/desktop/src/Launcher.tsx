import { useCallback, useEffect, useState } from "react";
import {
  ADAPTERS,
  type AdapterId,
  type LauncherApi,
  type LaunchInput,
  loadDir,
  problem,
  saveDir,
  tauriLauncher,
  type Worktree,
} from "./launcher.ts";

const field =
  "w-full rounded border border-neutral-700 bg-neutral-900 px-2 py-1 text-sm text-neutral-100";

function Worktrees({ api }: { api: LauncherApi }) {
  const [items, setItems] = useState<Worktree[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [confirm, setConfirm] = useState<string | null>(null);
  const refresh = useCallback(async () => {
    try {
      setItems(await api.worktrees());
    } catch (e) {
      setError(String(e));
    }
  }, [api]);
  useEffect(() => void refresh(), [refresh]);
  if (items.length === 0 && !error) return null;
  const remove = async (w: Worktree) => {
    setError(null);
    if (w.dirty && confirm !== w.id) {
      setConfirm(w.id);
      return;
    }
    try {
      await api.remove(w.id, w.dirty);
      setConfirm(null);
      await refresh();
    } catch (e) {
      setError(String(e));
    }
  };
  return (
    <section aria-label="worktrees" className="mt-4 flex flex-col gap-1 text-xs">
      <h3 className="font-semibold text-neutral-300">Agent worktrees</h3>
      {error && (
        <p role="alert" className="text-red-400">
          {error}
        </p>
      )}
      <ul className="flex flex-col gap-1">
        {items.map((w) => (
          <li key={w.id} className="flex items-center gap-2">
            <span className="truncate font-mono text-neutral-300" title={w.path}>
              {w.branch}
            </span>
            {w.dirty && (
              <span className="rounded bg-amber-500/20 px-1 text-amber-300">changes</span>
            )}
            {!w.exists && <span className="text-neutral-500">missing</span>}
            <button
              type="button"
              onClick={() => void remove(w)}
              className="ml-auto rounded px-2 text-neutral-400 hover:text-white"
            >
              {confirm === w.id ? "Discard changes and remove" : `Remove ${w.branch}`}
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}

/** Start an agent in a project directory, in its own git worktree by default. */
export function Launcher({
  api = tauriLauncher,
  onLaunched,
  onClose,
}: {
  api?: LauncherApi;
  onLaunched: (sessionId: string) => void;
  onClose: () => void;
}) {
  const [input, setInput] = useState<LaunchInput>(() => ({
    adapter: "claude",
    prompt: "",
    dir: loadDir(),
    model: "",
    worktree: true,
    base: "",
  }));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const set = <K extends keyof LaunchInput>(k: K, v: LaunchInput[K]) =>
    setInput((cur) => ({ ...cur, [k]: v }));
  const takesModel = ADAPTERS.find((a) => a.id === input.adapter)?.takesModel ?? false;
  const invalid = problem(input);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (invalid || busy) return;
    setBusy(true);
    setError(null);
    try {
      const r = await api.launch({ ...input, model: takesModel ? input.model : "" });
      saveDir(input.dir.trim());
      onLaunched(r.sessionId);
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <dialog
      open
      aria-label="new session"
      className="fixed inset-0 z-10 m-auto w-[34rem] max-w-[90vw] rounded border border-neutral-700 bg-neutral-950 p-5 text-neutral-100 shadow-xl"
    >
      <form onSubmit={(e) => void submit(e)} className="flex flex-col gap-3">
        <div className="flex items-center">
          <h2 className="text-lg font-semibold">New session</h2>
          <button
            type="button"
            aria-label="close launcher"
            onClick={onClose}
            className="ml-auto rounded px-2 text-neutral-400 hover:text-white"
          >
            ×
          </button>
        </div>
        <label className="flex flex-col gap-1 text-xs text-neutral-400">
          Agent
          <select
            className={field}
            value={input.adapter}
            onChange={(e) => set("adapter", e.target.value as AdapterId)}
          >
            {ADAPTERS.map((a) => (
              <option key={a.id} value={a.id}>
                {a.label}
              </option>
            ))}
          </select>
        </label>
        {takesModel && (
          <label className="flex flex-col gap-1 text-xs text-neutral-400">
            Model (optional)
            <input
              className={field}
              value={input.model}
              placeholder="the agent's default"
              onChange={(e) => set("model", e.target.value)}
            />
          </label>
        )}
        <label className="flex flex-col gap-1 text-xs text-neutral-400">
          Project directory
          <input
            className={field}
            value={input.dir}
            placeholder="/path/to/project"
            onChange={(e) => set("dir", e.target.value)}
          />
        </label>
        <label className="flex flex-col gap-1 text-xs text-neutral-400">
          Prompt
          <textarea
            className={`${field} h-24`}
            value={input.prompt}
            onChange={(e) => set("prompt", e.target.value)}
          />
        </label>
        <label className="flex items-center gap-2 text-sm text-neutral-300">
          <input
            type="checkbox"
            checked={input.worktree}
            onChange={(e) => set("worktree", e.target.checked)}
          />
          Work in its own git worktree
        </label>
        {input.worktree && (
          <label className="flex flex-col gap-1 text-xs text-neutral-400">
            Start from (branch, tag or commit; default HEAD)
            <input
              className={field}
              value={input.base}
              onChange={(e) => set("base", e.target.value)}
            />
          </label>
        )}
        {error && (
          <p role="alert" className="text-xs text-red-400">
            {error}
          </p>
        )}
        <div className="flex items-center gap-3">
          <button
            type="submit"
            disabled={busy || invalid !== null}
            className="rounded bg-emerald-600 px-3 py-1 text-sm text-white hover:bg-emerald-500 disabled:opacity-50"
          >
            {busy ? "Starting…" : "Start"}
          </button>
          {invalid && input.prompt !== "" && (
            <span className="text-xs text-neutral-500">{invalid}</span>
          )}
        </div>
      </form>
      <Worktrees api={api} />
    </dialog>
  );
}
