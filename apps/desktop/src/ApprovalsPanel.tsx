import { type Approval, type Fetcher, type Resolver, useApprovals } from "./approvals.ts";
import type { BoardStore } from "./board.ts";
import { useNow } from "./clock.ts";
import { duration } from "./format.ts";

function Expires({ at }: { at: number }) {
  const left = at - useNow();
  return <span>{left > 0 ? `denied in ${duration(left)}` : "expiring"}</span>;
}

function Item({
  a,
  resolve,
}: {
  a: Approval;
  resolve: (id: string, allow: boolean, alwaysTool?: string) => void;
}) {
  return (
    <li className="flex flex-col gap-1 rounded border border-amber-500/40 bg-amber-500/5 p-3 text-xs">
      <div className="flex items-baseline gap-2">
        <span className="font-medium text-neutral-200">{a.agent}</span>
        <span className="text-neutral-400">{a.tool}</span>
        {a.risk === "high" && (
          <span className="rounded bg-red-500/20 px-1 text-red-300">high risk</span>
        )}
        <span className="ml-auto text-neutral-500">
          <Expires at={a.expiresAt} />
        </span>
      </div>
      <p className="break-all font-mono text-neutral-300">{a.action}</p>
      <div className="flex gap-2">
        {a.canAllow && (
          <button
            type="button"
            onClick={() => resolve(a.id, true)}
            className="rounded bg-emerald-600 px-2 py-1 text-white hover:bg-emerald-500"
          >
            Allow
          </button>
        )}
        <button
          type="button"
          onClick={() => resolve(a.id, false)}
          className="rounded bg-neutral-700 px-2 py-1 text-neutral-100 hover:bg-neutral-600"
        >
          Deny
        </button>
        {a.canAllow && (
          <button
            type="button"
            onClick={() => resolve(a.id, true, a.tool)}
            className="ml-auto rounded px-2 py-1 text-neutral-400 hover:text-neutral-100"
          >
            Always allow {a.tool}
          </button>
        )}
      </div>
      {!a.canAllow && (
        <p className="text-neutral-500">
          This agent offers no one-time allow, so it can only be denied.
        </p>
      )}
    </li>
  );
}

/** Permission requests waiting for the user. Hidden when nothing waits. */
export function ApprovalsPanel({
  store,
  fetcher,
  resolver,
}: {
  store: BoardStore;
  fetcher?: Fetcher;
  resolver?: Resolver;
}) {
  const { items, error, resolve } = useApprovals(store, fetcher, resolver);
  if (items.length === 0 && !error) return null;
  return (
    <section
      id="approvals"
      tabIndex={-1}
      aria-label="approvals"
      className="flex flex-col gap-2 px-6 pb-3 outline-none"
    >
      <h2 className="text-sm font-semibold text-amber-300">{items.length} awaiting approval</h2>
      {error && (
        <p role="alert" className="text-xs text-red-400">
          {error}
        </p>
      )}
      <ul className="flex flex-col gap-2">
        {items.map((a) => (
          <Item key={a.id} a={a} resolve={(id, allow, tool) => void resolve(id, allow, tool)} />
        ))}
      </ul>
    </section>
  );
}
