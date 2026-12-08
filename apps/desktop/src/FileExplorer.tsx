import { useEffect, useRef, useState } from "react";
import { describeError } from "./errors.ts";
import { type FilesApi, type Listing, step, tauriFiles } from "./files.ts";
import { useMainKeys } from "./mainFocus.ts";

const MARK = { dir: "/", link: "@", file: "" } as const;

/**
 * A Vim-style explorer for a session's folder: j and k move, l or Enter goes in, h goes up, gg and G
 * jump. rookd only lists folders inside a project, so the explorer never leaves it.
 */
export function FileExplorer({ root, api = tauriFiles }: { root: string; api?: FilesApi }) {
  const [path, setPath] = useState(root);
  const [listing, setListing] = useState<Listing | null>(null);
  const [cursor, setCursor] = useState(0);
  const [error, setError] = useState<string | null>(null);
  // The folder just left, so going up lands the cursor on it.
  const from = useRef<string | null>(null);

  // A new session folder starts the explorer over.
  // biome-ignore lint/correctness/useExhaustiveDependencies: only the root restarts it
  useEffect(() => setPath(root), [root]);

  useEffect(() => {
    let gone = false;
    api
      .list(path)
      .then((l) => {
        if (gone) return;
        setListing(l);
        setError(null);
        const left = from.current;
        const i = left ? l.entries.findIndex((e) => left === `${l.path}/${e.name}`) : -1;
        setCursor(Math.max(0, i));
      })
      .catch((e) => !gone && setError(describeError(e)));
    return () => {
      gone = true;
    };
  }, [path, api]);

  const active = useMainKeys((action) => {
    if (!listing) return false;
    const next = step(listing, cursor, action);
    if (next.type === "cursor") setCursor(next.cursor);
    else if (next.type === "go") {
      from.current = action.type === "close" ? listing.path : null;
      setPath(next.path);
    } else return false;
    return true;
  });

  return (
    <section aria-label="files" className="flex h-full min-h-0 flex-col gap-2 text-xs">
      <p className="truncate font-hud text-hud-dim" title={listing?.path ?? path}>
        {listing?.path ?? path}
      </p>
      {error && (
        <p role="alert" className="text-hud-red">
          {error}
        </p>
      )}
      {listing && listing.entries.length === 0 && <p className="text-hud-dim">Empty folder.</p>}
      {listing?.truncated && (
        <p role="note" className="text-hud-gold">
          This folder has more entries than are shown.
        </p>
      )}
      <ul aria-label="entries" className="min-h-0 flex-1 overflow-auto font-mono">
        {listing?.parent && (
          <li>
            <button
              type="button"
              onClick={() => {
                from.current = listing.path;
                setPath(listing.parent as string);
              }}
              className="w-full px-1 py-0.5 text-left text-hud-dim hover:bg-hud-panel"
            >
              ../
            </button>
          </li>
        )}
        {listing?.entries.map((e, i) => (
          <li key={e.name}>
            <button
              type="button"
              aria-current={i === cursor ? "true" : undefined}
              data-keys={active && i === cursor ? "true" : undefined}
              onClick={() => {
                setCursor(i);
                const next = step(listing, i, { type: "open" });
                if (next.type === "go") {
                  from.current = null;
                  setPath(next.path);
                }
              }}
              className={`w-full px-1 py-0.5 text-left ${i === cursor ? "bg-hud-cyan/10 text-hud-cyan" : e.kind === "file" ? "text-hud-ice" : "text-hud-gold"} hover:bg-hud-panel`}
            >
              {e.name}
              {MARK[e.kind]}
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}
