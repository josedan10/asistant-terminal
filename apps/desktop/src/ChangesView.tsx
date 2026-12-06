import { type RefObject, useEffect, useMemo, useRef, useState } from "react";
import {
  type Changes,
  type ChangesApi,
  describeBase,
  type FileDiff,
  parsePatch,
  tauriChanges,
} from "./changes.ts";
import { describeError } from "./errors.ts";
import { scrollFor, useMainKeys } from "./mainFocus.ts";

const STATUS: Record<FileDiff["status"], string> = {
  added: "A",
  deleted: "D",
  modified: "M",
  renamed: "R",
};

const LINE: Record<string, string> = {
  add: "bg-emerald-500/10 text-emerald-200",
  del: "bg-red-500/10 text-red-200",
  ctx: "text-hud-ice",
  note: "text-hud-dim italic",
};

const SIGN: Record<string, string> = { add: "+", del: "-", ctx: " ", note: "" };

/**
 * What a session changed in its folder: the changed files on the left, the selected file's diff
 * on the right. It reads again when `version` changes (the session's state) or on Refresh.
 */
export function ChangesView({
  sessionId,
  version,
  api = tauriChanges,
}: {
  sessionId: string;
  version: string | number;
  api?: ChangesApi;
}) {
  const [changes, setChanges] = useState<Changes | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [reload, setReload] = useState(0);
  const [picked, setPicked] = useState<string | null>(null);

  // biome-ignore lint/correctness/useExhaustiveDependencies: version and reload only trigger a read
  useEffect(() => {
    let gone = false;
    setBusy(true);
    api
      .load(sessionId)
      .then((c) => {
        if (gone) return;
        setChanges(c);
        setError(null);
      })
      .catch((e) => !gone && setError(describeError(e)))
      .finally(() => !gone && setBusy(false));
    return () => {
      gone = true;
    };
  }, [sessionId, api, version, reload]);

  const files = useMemo(() => parsePatch(changes?.patch ?? ""), [changes]);
  const file = files.find((f) => f.path === picked) ?? files[0] ?? null;
  const diff = useRef<HTMLElement>(null);
  const active = useMainKeys((action) => {
    // j, k, gg and G pick the file; the paging keys scroll its diff.
    if (action.type === "page") return scrollFor(diff.current, action);
    if (files.length === 0) return false;
    const now = file ? files.indexOf(file) : 0;
    let next: number;
    if (action.type === "move") next = Math.min(files.length - 1, Math.max(0, now + action.by));
    else if (action.type === "goto")
      next =
        action.where === "first"
          ? 0
          : action.where === "last"
            ? files.length - 1
            : Math.min(files.length, Math.max(1, action.where)) - 1;
    else return false;
    setPicked(files[next]?.path ?? null);
    if (diff.current) diff.current.scrollTop = 0;
    return true;
  });
  const additions = files.reduce((n, f) => n + f.additions, 0);
  const deletions = files.reduce((n, f) => n + f.deletions, 0);

  return (
    <section aria-label="changes" className="flex h-full min-h-0 flex-col gap-2 text-xs">
      <div className="flex flex-wrap items-center gap-3 text-hud-dim">
        {changes?.git && <span>{describeBase(changes)}</span>}
        {files.length > 0 && (
          <span>
            {files.length} {files.length === 1 ? "file" : "files"} ·{" "}
            <span className="text-emerald-300">+{additions}</span>{" "}
            <span className="text-red-300">-{deletions}</span>
          </span>
        )}
        <button
          type="button"
          onClick={() => setReload((n) => n + 1)}
          disabled={busy}
          className="ml-auto border border-hud-line px-2 py-0.5 text-hud-ice hover:border-hud-cyan disabled:opacity-40"
        >
          {busy ? "Reading…" : "Refresh"}
        </button>
      </div>
      {error && (
        <p role="alert" className="text-hud-red">
          {error}
        </p>
      )}
      {changes && !changes.git && (
        <p className="text-hud-dim">This session's folder is not a git repository.</p>
      )}
      {changes?.git && files.length === 0 && <p className="text-hud-dim">No changes.</p>}
      {changes?.truncated && (
        <p role="note" className="text-hud-gold">
          The diff is too large to show in full; only the first part is here.
        </p>
      )}
      {changes && changes.untrackedSkipped > 0 && (
        <p role="note" className="text-hud-dim">
          {changes.untrackedSkipped} new {changes.untrackedSkipped === 1 ? "file is" : "files are"}{" "}
          not shown (too large, a link, or an unusual name).
        </p>
      )}
      {files.length > 0 && (
        <div className="flex min-h-0 flex-1 gap-2">
          <nav
            aria-label="changed files"
            className="flex w-56 shrink-0 flex-col overflow-auto border-r border-hud-line pr-1"
          >
            {files.map((f) => (
              <button
                key={f.path}
                type="button"
                aria-current={f === file ? "true" : undefined}
                data-keys={active && f === file ? "true" : undefined}
                onClick={() => setPicked(f.path)}
                title={f.from ? `${f.from} → ${f.path}` : f.path}
                className={`flex items-center gap-1 px-1 py-0.5 text-left ${f === file ? "bg-hud-cyan/10 text-hud-cyan" : "text-hud-ice hover:bg-hud-panel"}`}
              >
                <span className="w-3 font-hud text-hud-dim">{STATUS[f.status]}</span>
                <span className="min-w-0 flex-1 truncate">{f.path}</span>
                <span className="text-emerald-300">+{f.additions}</span>
                <span className="text-red-300">-{f.deletions}</span>
              </button>
            ))}
          </nav>
          {file && <FileView file={file} scroller={diff} />}
        </div>
      )}
    </section>
  );
}

function FileView({ file, scroller }: { file: FileDiff; scroller: RefObject<HTMLElement | null> }) {
  return (
    <section
      ref={scroller}
      aria-label={`diff of ${file.path}`}
      className="min-w-0 flex-1 overflow-auto bg-neutral-950 font-mono"
    >
      <p className="sticky top-0 border-b border-hud-line bg-neutral-950 px-2 py-1 text-hud-cyan">
        {file.from ? `${file.from} → ${file.path}` : file.path}
      </p>
      {file.binary && <p className="px-2 py-1 text-hud-dim">Binary file; no preview.</p>}
      {!file.binary && file.hunks.length === 0 && (
        <p className="px-2 py-1 text-hud-dim">
          {file.status === "renamed" ? "Renamed without changes." : "Empty file."}
        </p>
      )}
      {file.hunks.map((h, n) => (
        // Hunks are a parsed snapshot that never reorders, so the index is a stable key.
        // biome-ignore lint/suspicious/noArrayIndexKey: see above
        <table key={n} className="w-full border-collapse">
          <tbody>
            <tr>
              <td colSpan={3} className="bg-hud-cyan/5 px-2 text-hud-dim">
                {h.header}
              </td>
            </tr>
            {h.lines.map((l, i) => (
              // biome-ignore lint/suspicious/noArrayIndexKey: lines of a fixed hunk
              <tr key={i} data-kind={l.kind} className={LINE[l.kind]}>
                <td className="w-10 select-none pr-1 text-right text-hud-dim">{l.old ?? ""}</td>
                <td className="w-10 select-none pr-2 text-right text-hud-dim">{l.new ?? ""}</td>
                <td className="whitespace-pre pr-2">
                  <span className="select-none">{SIGN[l.kind]}</span>
                  {l.text}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      ))}
    </section>
  );
}
